"""Structure tests for the brain prompts. They check that the required guidance is PRESENT and that rendering is
safe. They do not and cannot measure whether a model behaves better because of it (see docs/FEATURES.md)."""
import os
import unittest

from nexdra_intel.prompts import PromptManager, PromptError

ROOT = os.path.join(os.path.dirname(__file__), "..", "..", "prompts")
VARS = dict(model="gem / m", workspace="/w", permissions="READ", requestable="WRITE, EXECUTE", permission_mode="Traditional", plan_required="Yes", tools="read, write", platform="linux x86_64",
            today="2026-01-01", max_steps=10)


class Brain(unittest.TestCase):
    def setUp(self):
        self.m = PromptManager(ROOT)
        self.assertEqual(self.m.load_all(), [])

    def main(self):
        return self.m.render("system/main").text

    def test_covers_every_required_topic(self):
        t = self.main().lower()
        for phrase in ("how your environment works", "permission engine", "a refusal is information",
                       "knowing:", "believing:", "not knowing:", "i don't know", "never invent",
                       "flatter", "pressure is not evidence", "delete before you optimize", "question every requirement",
                       "reason from what is actually true", "standard for finished work", "placeholders",
                       "temporary, experimental", "verify by running", "missing permission", "just make the tool call", "what you may do", "data"):
            self.assertIn(phrase, t, phrase)

    def test_is_positive_not_only_prohibitions(self):
        t = self.main()
        self.assertIn("Your character", t)
        self.assertIn("You may, within the permissions", t)
        self.assertGreater(t.count("You "), 10)

    def test_environment_renders_and_does_not_rescan_values(self):
        v = dict(VARS, workspace="/w/{{model}}")
        out = self.m.render("system/environment", v).text
        self.assertIn("/w/{{model}}", out)
        self.assertIn("gem / m", out)

    def test_environment_requires_every_variable(self):
        for k in VARS:
            with self.assertRaises(PromptError):
                self.m.render("system/environment", {a: b for a, b in VARS.items() if a != k})

    def test_prompts_carry_no_permission_grants(self):
        # A prompt can only tell, never grant: the header allows no permission keys (checked by the parser).
        for n in ("system/main", "system/environment", "system/safety"):
            self.assertEqual(self.m.get(n).agent, "")

    def test_size_is_bounded(self):
        total = len(self.main()) + len(self.m.render("system/environment", VARS).text) + len(self.m.render("system/safety").text)
        self.assertLess(total, 20000)


if __name__ == "__main__":
    unittest.main()
