import os
import tempfile
import time
import unittest

from nexdra_intel.prompts import FALLBACKS, PromptError, PromptManager, parse_prompt

GOOD = "---\nid: tasks/x\nversion: 1.0.0\nvariables: a, b\n---\nHello {{a}} and {{b}}.\n"
REPO_PROMPTS = os.path.join(os.path.dirname(__file__), "..", "..", "prompts")


def make(files):
    d = tempfile.mkdtemp(prefix="nexdra-prompts-")
    for name, text in files.items():
        p = os.path.join(d, name + ".md")
        os.makedirs(os.path.dirname(p), exist_ok=True)
        with open(p, "w") as f:
            f.write(text)
    return d


class PromptTests(unittest.TestCase):
    def test_repository_prompts_all_load_without_problems(self):
        m = PromptManager(REPO_PROMPTS)
        self.assertEqual(m.load_all(), [])
        for required in ("system/main", "system/safety", "tasks/planning", "tasks/execution", "tasks/verification",
                         "agents/orchestrator", "templates/default"):
            self.assertIn(required, m.names())

    def test_render_and_metadata(self):
        m = PromptManager(make({"tasks/x": GOOD}))
        m.load_all()
        r = m.render("tasks/x", {"a": "one", "b": 2})
        self.assertEqual(r.text, "Hello one and 2.")
        meta = r.metadata()
        self.assertEqual((meta["prompt"], meta["version"], meta["fallback"]), ("tasks/x", "1.0.0", False))
        self.assertEqual(len(meta["sha256"]), 64)

    def test_missing_and_extra_variables_fail(self):
        m = PromptManager(make({"tasks/x": GOOD}))
        m.load_all()
        with self.assertRaises(PromptError):
            m.render("tasks/x", {"a": "1"})
        with self.assertRaises(PromptError):
            m.render("tasks/x", {"a": "1", "b": "2", "c": "3"})
        with self.assertRaises(PromptError):
            m.render("tasks/x", {"a": "1", "b": ["list"]})

    def test_values_are_not_re_expanded(self):
        m = PromptManager(make({"tasks/x": GOOD}))
        m.load_all()
        r = m.render("tasks/x", {"a": "{{b}}", "b": "B"})
        self.assertEqual(r.text, "Hello {{b}} and B.")

    def test_invalid_files_are_reported_and_skipped(self):
        d = make({"tasks/x": GOOD,
                  "tasks/nohdr": "no header",
                  "tasks/undeclared": "---\nid: tasks/undeclared\nversion: 1\n---\n{{zzz}}",
                  "tasks/unused": "---\nid: tasks/unused\nversion: 1\nvariables: q\n---\nbody",
                  "tasks/wrongid": "---\nid: tasks/other\nversion: 1\n---\nbody",
                  "tasks/noversion": "---\nid: tasks/noversion\n---\nbody"})
        m = PromptManager(d)
        problems = m.load_all()
        self.assertEqual(m.names(), ["tasks/x"])
        self.assertEqual(len(problems), 5)

    def test_a_prompt_cannot_declare_permissions(self):
        for key in ("permissions", "grant", "allow", "tools", "role", "isolation"):
            with self.assertRaises(PromptError, msg=key):
                parse_prompt("x/y", f"---\nid: x/y\nversion: 1\n{key}: ALL\n---\nbody")

    def test_prompt_module_does_not_depend_on_permissions(self):
        src = open(os.path.join(os.path.dirname(__file__), "..", "nexdra_intel", "prompts.py")).read()
        for word in ("import permission", "from permission", "protocol", "subprocess", "socket"):
            self.assertNotIn(word, src.lower().replace("security rule: a prompt only controls", ""))

    def test_name_validation_blocks_traversal(self):
        m = PromptManager(make({"tasks/x": GOOD}))
        for bad in ("../x", "/etc/passwd", "tasks/../../x", "TASKS/X", "tasks/x.md", "", "a//b", "tasks\\x"):
            with self.assertRaises(PromptError, msg=bad):
                m.get(bad)

    def test_symlink_escape_is_blocked(self):
        d = make({"tasks/x": GOOD})
        outside = make({"secret": "---\nid: secret\nversion: 1\n---\nsecret"})
        os.symlink(os.path.join(outside, "secret.md"), os.path.join(d, "tasks", "link.md"))
        m = PromptManager(d)
        m.load_all()
        self.assertNotIn("tasks/link", m.names())
        self.assertTrue(any("escapes" in p for p in m.problems))

    def test_safe_reload_keeps_last_good_version(self):
        d = make({"tasks/x": GOOD})
        m = PromptManager(d)
        m.load_all()
        path = os.path.join(d, "tasks", "x.md")
        time.sleep(0.01)
        with open(path, "w") as f:
            f.write(GOOD.replace("1.0.0", "2.0.0"))
        self.assertEqual(m.reload_changed(), ["tasks/x"])
        self.assertEqual(m.get("tasks/x").version, "2.0.0")
        time.sleep(0.01)
        with open(path, "w") as f:
            f.write("---\nbroken")
        self.assertEqual(m.reload_changed(), [])
        self.assertTrue(m.problems)
        self.assertEqual(m.get("tasks/x").version, "2.0.0", "invalid edit must not replace the good prompt")
        self.assertEqual(m.reload_changed(), [], "unchanged invalid file is not retried")

    def test_missing_main_prompt_uses_reported_fallback(self):
        m = PromptManager(make({"tasks/x": GOOD}))
        m.load_all()
        r = m.render("system/main")
        self.assertTrue(r.fallback)
        self.assertEqual(r.text, FALLBACKS["system/main"])
        self.assertTrue(any("fallback" in p for p in m.problems))
        with self.assertRaises(PromptError):
            m.render("tasks/missing")

    def test_missing_directory_is_reported(self):
        m = PromptManager("/nonexistent/prompts")
        self.assertTrue(m.load_all())

    def test_agent_association(self):
        m = PromptManager(REPO_PROMPTS)
        m.load_all()
        self.assertEqual([p.name for p in m.for_agent("planner")], ["tasks/planning"])


if __name__ == "__main__":
    unittest.main()
