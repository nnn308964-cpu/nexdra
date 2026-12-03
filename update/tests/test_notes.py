"""Every update must come with an explanation, and the explanation is shown, scrollable, while the update installs.

Run with: python update/tests/test_notes.py
"""
import io
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import test_update as tu  # noqa: E402  (its path set-up makes nexdra_update importable)
import nexdra_update as nu  # noqa: E402

REPO = os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
LONG = "# Version %s\n\nWhat changed and what it means for you, written for a person, in enough words to be an explanation.\n"


class Mandatory(tu.Env):
    def without_notes(self):
        f = tu.v2()
        del f["updates/0.2.0/OVERVIEW.md"]
        return f

    def test_an_update_without_an_explanation_is_refused_and_nothing_changes(self):
        self.inst.state()
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(self.without_notes())))
        msg = str(cm.exception)
        self.assertIn("UPDATE REFUSED", msg)
        self.assertIn("updates/0.2.0/OVERVIEW.md is missing", msg)
        self.assertIn("Nothing was changed", msg)
        self.assertEqual(self.inst.version(), "0.1.0")
        self.assertFalse(self.exists("app/new.py"))

    def test_an_empty_or_token_overview_is_refused_too(self):
        self.inst.state()
        f = tu.v2()
        f["updates/0.2.0/OVERVIEW.md"] = "# 0.2.0\n\nupdate\n"
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(f)))
        self.assertIn("too short", str(cm.exception))

    def test_notes_for_another_version_do_not_count(self):
        self.inst.state()
        f = tu.v2()
        del f["updates/0.2.0/OVERVIEW.md"]
        f["updates/0.9.9/OVERVIEW.md"] = LONG % "0.9.9"
        with self.assertRaises(nu.UpdateError):
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(f)))

    def test_a_dry_run_and_diff_report_the_missing_explanation(self):
        self.inst.state()
        with self.assertRaises(nu.UpdateError):
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(self.without_notes()), dry_run=True))
        d = nu.cmd_diff(self.inst, self.args(from_zip=self.zip_of(self.without_notes(), "n.zip"), repo="me/x"))
        self.assertEqual(d["notes"], [])
        self.assertIn("missing", d["notes_error"])
        self.assertIn("MISSING", nu.render("diff", d))

    def test_diff_lists_the_explanation_files(self):
        self.inst.state()
        f = tu.v2()
        f["updates/0.2.0/UPGRADE.md"] = "# Upgrading\n\nNothing to do.\n"
        d = nu.cmd_diff(self.inst, self.args(from_zip=self.zip_of(f), repo="me/x"))
        self.assertEqual(d["notes"], ["OVERVIEW.md", "UPGRADE.md"])
        self.assertIn("explanation: OVERVIEW.md, UPGRADE.md", nu.render("diff", d))

    def test_the_stage_for_a_new_updater_also_needs_the_explanation(self):
        self.inst.state()
        with self.assertRaises(nu.UpdateError):
            nu.Install.prepare(self.inst, nu.Archive(self.zip_of(self.without_notes()), self.inst.policy), self.inst.state(), "abort", False, "update/")

    def test_the_installed_explanation_can_be_read_back(self):
        self.inst.state()
        nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(tu.v2())))
        out = nu.cmd_notes(self.inst, self.args(version=None))
        self.assertEqual([n for n, _ in out["notes"]], ["OVERVIEW.md"])
        self.assertIn("What is new", nu.render("notes", out))
        self.assertEqual(nu.cmd_notes(self.inst, self.args(version="0.1.0"))["notes"][0][0], "OVERVIEW.md")
        self.assertIn("no updates/", nu.cmd_notes(self.inst, self.args(version="9.9.9"))["note"])

    def test_this_repository_explains_its_own_version(self):
        with open(os.path.join(REPO, "VERSION")) as f:
            v = f.read().strip()
        p = os.path.join(REPO, "updates", v, "OVERVIEW.md")
        self.assertTrue(os.path.isfile(p), "every release needs updates/%s/OVERVIEW.md (see RELEASE.md)" % v)
        with open(p, encoding="utf-8") as f:
            self.assertGreaterEqual(len("".join(f.read().split())), nu.MIN_NOTES_CHARS)


class Wrapping(unittest.TestCase):
    def test_lines_never_exceed_the_width_and_structure_is_kept(self):
        text = "# Title\n\nA very long paragraph " + "word " * 60 + "\n\n- a bullet that is long " + "x " * 40 + "\n"
        lines = nu.wrap_notes([("OVERVIEW.md", text)], 40)
        self.assertTrue(all(len(l) <= 40 for l in lines))
        self.assertEqual(lines[0], "# Title")
        self.assertIn("", lines)
        bullets = [l for l in lines if l.startswith("- ")]
        self.assertEqual(len(bullets), 1)
        self.assertTrue(any(l.startswith("  ") for l in lines), "wrapped bullet lines are indented")

    def test_several_files_are_separated_by_a_rule_with_the_file_name(self):
        lines = nu.wrap_notes([("OVERVIEW.md", "one"), ("UPGRADE.md", "two")], 40)
        self.assertTrue(any("UPGRADE.md" in l and l.startswith("---") for l in lines))


class Screen(unittest.TestCase):
    def state(self, n=60):
        return nu.ScreenState("TITLE", ["line %d" % i for i in range(n)])

    def test_the_screen_has_exactly_the_requested_size(self):
        for cols, rows in ((40, 12), (80, 24), (120, 40), (30, 8)):
            out = nu.render_screen(self.state(), cols, rows)
            self.assertEqual(len(out), max(8, rows))
            self.assertTrue(all(len(l) <= max(30, cols) for l in out), (cols, rows))

    def test_scroll_is_clamped_and_keys_move_it(self):
        st = self.state(60)
        body = 18  # rows 24 - 6
        nu.render_screen(st, 80, 24)
        for key, expect in (("down", 1), ("down", 2), ("up", 1), ("pgdn", 1 + 17), ("home", 0), ("end", 60 - body), ("pgdn", 60 - body), ("up", 60 - body - 1)):
            nu.apply_key(st, key, body)
            self.assertEqual(st.scroll, expect, key)
        nu.apply_key(st, "home", body)
        nu.apply_key(st, "up", body)
        self.assertEqual(st.scroll, 0)

    def test_it_shows_where_you_are_and_that_there_is_more(self):
        st = self.state(60)
        first = nu.render_screen(st, 80, 24)
        self.assertTrue(any("1-18 of 60" in l for l in first))
        self.assertTrue(first[2].endswith("  "), "no up arrow at the top")
        nu.apply_key(st, "pgdn", 18)
        later = nu.render_screen(st, 80, 24)
        self.assertIn("^", later[2])
        self.assertIn("line 17", "\n".join(later))

    def test_short_notes_need_no_scrolling(self):
        st = nu.ScreenState("T", ["only", "two"])
        out = nu.render_screen(st, 80, 24)
        self.assertFalse(any(" of " in l and "-" in l and "[" in l for l in out))
        nu.apply_key(st, "pgdn", 18)
        self.assertEqual(st.scroll, 0)

    def test_the_footer_shows_the_phase_a_bar_and_the_keys_and_then_the_result(self):
        st = self.state(5)
        st.phase, st.done, st.total = "Installing the new files", 5, 10
        out = "\n".join(nu.render_screen(st, 80, 24))
        self.assertIn("Installing the new files", out)
        self.assertRegex(out, r"\[#+-+\]\s+50%")
        self.assertIn("Do not close this window", out)
        st.status = "done"
        self.assertIn("FINISHED", "\n".join(nu.render_screen(st, 80, 24)))
        self.assertIn("Enter: continue", "\n".join(nu.render_screen(st, 80, 24)))
        st.status, st.message = "failed", "disk full"
        self.assertIn("STOPPED. disk full", "\n".join(nu.render_screen(st, 80, 24)))

    def test_enter_only_ends_the_screen_when_the_update_is_over(self):
        st = self.state(5)
        self.assertFalse(nu.apply_key(st, "enter", 18))
        st.status = "done"
        self.assertTrue(nu.apply_key(st, "enter", 18))


class FakeKeys:
    """Feeds keys to the screen: first some scroll keys while the update runs, then Enter."""

    auto_continue = True

    def __init__(self, keys):
        self.keys = list(keys)

    def __enter__(self):
        return self

    def __exit__(self, *a):
        return False

    def read(self, timeout=0.0):
        import time
        time.sleep(0.005)
        return self.keys.pop(0) if self.keys else "enter"


class Size:
    columns, lines = 80, 24


class Run(tu.Env):
    def test_the_screen_runs_the_update_in_the_background_and_waits_for_enter(self):
        self.inst.state()
        out = io.StringIO()
        notes = [("OVERVIEW.md", "\n".join("note line %d" % i for i in range(80)))]
        mode = nu.UpdateMode(self.inst, ui_enabled=True)
        screen = nu.NotesScreen("T", notes, keys=FakeKeys(["pgdn", "down", "up", "end", "home"]), out=out, size=lambda: Size)
        import time

        def work():
            mode.phase("Installing the new files")
            for i in range(1, 11):
                mode.progress(i, 10)
                time.sleep(0.02)
            return {"applied": True}
        self.assertEqual(screen.run(work, mode), {"applied": True})
        text = out.getvalue()
        self.assertIn("\x1b[?1049h", text, "it uses the alternate screen")
        self.assertIn("\x1b[?1049l", text, "and leaves it")
        self.assertIn("note line 0", text)
        self.assertIn("Installing the new files", text)
        self.assertIn("FINISHED", text)
        self.assertIsNone(mode.screen)

    def test_a_failing_update_is_shown_on_the_screen_and_then_raised(self):
        out = io.StringIO()
        mode = nu.UpdateMode(self.inst, ui_enabled=True)
        screen = nu.NotesScreen("T", [("OVERVIEW.md", "text " * 40)], keys=FakeKeys([]), out=out, size=lambda: Size)

        def work():
            raise nu.UpdateError("the disk is full")
        with self.assertRaises(nu.UpdateError):
            screen.run(work, mode)
        self.assertIn("STOPPED. the disk is full", out.getvalue())

    def test_apply_shows_the_explanation_as_plain_text_without_a_terminal(self):
        from contextlib import redirect_stdout
        self.inst.state()
        buf = io.StringIO()
        a = self.args(from_zip=self.zip_of(tu.v2()))
        a.ui = True
        with redirect_stdout(buf):
            nu.cmd_apply(self.inst, a)
        out = buf.getvalue()
        self.assertIn("ABOUT THIS UPDATE (version 0.2.0)", out)
        self.assertIn("What is new: a new module", out)
        self.assertLess(out.index("ABOUT THIS UPDATE"), out.index("Installing the new files"), "the explanation comes before the installing")


if __name__ == "__main__":
    unittest.main()
