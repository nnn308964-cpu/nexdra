"""Strict integrity: the person changed a system file, so the update stops and says so.

Run with: python update/tests/test_strict.py
"""
import json
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import test_update as tu  # noqa: E402  (its path set-up makes nexdra_update importable)
import nexdra_update as nu  # noqa: E402

v2 = tu.v2


class StrictIntegrity(tu.Env):
    def test_editing_a_file_upstream_did_not_even_change_still_refuses_the_update(self):
        self.inst.state()
        with open(os.path.join(self.root, "run.sh"), "w", newline="") as f:
            f.write("echo my own change\n")  # run.sh is identical in v1 and v2
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))
        msg = str(cm.exception)
        self.assertIn("UPDATE REFUSED", msg)
        self.assertIn("edited:", msg)
        self.assertIn("run.sh", msg)
        self.assertIn("update restore --all", msg)
        self.assertIn("update detach", msg)
        self.assertIn("--discard-changes", msg)
        self.assertEqual(self.inst.version(), "0.1.0")
        self.assertFalse(self.exists("app/new.py"), "not even the safe files were applied")
        self.assertEqual(self.read("run.sh"), "echo my own change\n", "the person's edit is untouched")

    def test_a_deleted_system_file_refuses_the_update_and_is_named_as_deleted(self):
        self.inst.state()
        os.remove(os.path.join(self.root, "run.sh"))  # upstream did not change run.sh
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))
        self.assertIn("deleted:", str(cm.exception))
        self.assertIn("run.sh", str(cm.exception))
        self.assertFalse(self.exists("run.sh"))

    def test_a_file_deleted_here_that_upstream_also_changed_is_a_conflict(self):
        self.inst.state()
        os.remove(os.path.join(self.root, "app", "main.py"))  # v2 changes app/main.py
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))
        self.assertIn("edited here AND upstream:", str(cm.exception))

    def test_a_dry_run_is_refused_too_so_a_preview_never_hides_the_problem(self):
        self.inst.state()
        with open(os.path.join(self.root, "run.sh"), "w") as f:
            f.write("changed")
        with self.assertRaises(nu.UpdateError):
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2()), dry_run=True))

    def test_discard_changes_updates_everything_and_rollback_brings_the_edits_back(self):
        self.inst.state()
        with open(os.path.join(self.root, "run.sh"), "w", newline="") as f:
            f.write("my run\n")
        os.remove(os.path.join(self.root, "app", "main.py"))
        res = nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2()), on_conflict="overwrite"))
        self.assertTrue(res["applied"])
        self.assertEqual(self.read("run.sh"), "#!/bin/sh\necho 1\n", "the edited file is back to the shipped version")
        self.assertEqual(self.read("app/main.py"), "print('v2')\n")
        self.assertTrue(nu.cmd_verify(self.inst, self.args())["clean"])
        nu.cmd_rollback(self.inst, self.args(id=None))
        self.assertEqual(self.read("run.sh"), "my run\n", "the backup kept the edit")
        self.assertFalse(self.exists("app/main.py"), "and the deletion is restored too")

    def test_status_and_verify_name_every_kind_of_change(self):
        self.inst.state()
        with open(os.path.join(self.root, "run.sh"), "w") as f:
            f.write("x")
        os.remove(os.path.join(self.root, "app", "old.py"))
        with open(os.path.join(self.root, "stray.txt"), "w") as f:
            f.write("mine")
        s = nu.cmd_status(self.inst, self.args(repo="me/fork"))
        self.assertEqual((s["modified"], s["missing"], s["extra"]), (["run.sh"], ["app/old.py"], ["stray.txt"]))
        text = nu.render("status", s)
        self.assertIn("UPDATES ARE BLOCKED", text)
        self.assertIn("run.sh", text)
        self.assertFalse(nu.cmd_verify(self.inst, self.args())["clean"])

    @unittest.skipIf(os.name == "nt", "no executable bit on Windows")
    def test_losing_the_executable_bit_counts_as_a_change(self):
        os.chmod(os.path.join(self.root, "run.sh"), 0o755)
        self.inst.adopt()  # run.sh is executable in the baseline
        os.chmod(os.path.join(self.root, "run.sh"), 0o644)
        self.assertEqual(nu.cmd_status(self.inst, self.args(repo="me/fork"))["modified"], ["run.sh"])

    def test_an_edited_update_record_is_detected_and_refused(self):
        self.inst.state()
        with open(self.inst.state_file) as f:
            data = json.load(f)
        data["files"]["app/main.py"][0] = "0" * 64  # someone hides a change by editing the record
        with open(self.inst.state_file, "w") as f:
            json.dump(data, f)
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_status(self.inst, self.args(repo="me/fork"))
        self.assertIn("edited or damaged", str(cm.exception))

    def test_a_stray_file_that_collides_with_a_new_upstream_file_is_a_conflict(self):
        self.inst.state()
        os.makedirs(os.path.join(self.root, "app"), exist_ok=True)
        with open(os.path.join(self.root, "app", "new.py"), "w", newline="") as f:
            f.write("my own new.py\n")  # upstream v2 adds app/new.py
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))
        self.assertIn("app/new.py", str(cm.exception))

    def test_a_clean_install_still_updates(self):
        self.inst.state()
        self.assertTrue(nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(v2())))["applied"])

    def test_check_warns_before_the_person_tries_to_apply(self):
        self.inst.state()
        with open(os.path.join(self.root, "run.sh"), "w") as f:
            f.write("x")
        text = nu.render("check", {"available": True, "installed_version": "0.1.0", "remote_version": "0.2.0", "remote_sha": "a" * 40, "blocked": True, "local_changes": 1})
        self.assertIn("WARNING", text)
        self.assertIn("refuse", text)


class StrictNetwork(tu.Network):
    def test_check_reports_the_blocked_state(self):
        self.inst.state()
        with open(os.path.join(self.root, "run.sh"), "w") as f:
            f.write("my edit")
        out = nu.cmd_check(self.inst, self.args())
        self.assertTrue(out["blocked"])
        self.assertEqual(out["local_changes"], 1)

    def test_restore_gets_an_untouched_file_back_from_the_latest_snapshot_and_then_the_update_goes_through(self):
        self.inst.state()
        with open(os.path.join(self.root, "run.sh"), "w", newline="") as f:
            f.write("my edit\n")
        out = nu.cmd_restore(self.inst, self.args(all=True, paths=[]))
        self.assertEqual(out["restored"], ["run.sh"])
        self.assertEqual(self.read("run.sh"), "#!/bin/sh\necho 1\n")
        self.assertTrue(nu.cmd_verify(self.inst, self.args())["clean"])
        nu.cmd_apply(self.inst, self.args())
        self.assertEqual(self.inst.version(), "0.2.0")

    def test_restore_says_so_when_upstream_has_changed_the_file_since(self):
        self.inst.state()
        with open(os.path.join(self.root, "app", "main.py"), "w") as f:
            f.write("my edit\n")  # v2 changed this file upstream
        out = nu.cmd_restore(self.inst, self.args(all=True, paths=[]))
        self.assertEqual(out["not_restorable"], ["app/main.py"])
        self.assertIn("--discard-changes", out["note"])


if __name__ == "__main__":
    unittest.main()
