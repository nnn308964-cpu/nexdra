"""Every standing rule carries its reason, and the plan-before-acting rule is in the system prompt."""
import pathlib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2] / "prompts" / "system"


class RulesHaveReasons(unittest.TestCase):
    def test_every_safety_rule_has_a_reason(self):
        bullets = [l for l in (ROOT / "safety.md").read_text().splitlines() if l.startswith("- ")]
        self.assertGreaterEqual(len(bullets), 5)
        for b in bullets:
            self.assertIn("Reason:", b, f"safety rule without a reason: {b[:60]}")

    def test_the_plan_rule_states_rule_and_reason(self):
        text = (ROOT / "main.md").read_text()
        section = text.split("# Plan before you act")[1].split("# How you work with the user")[0]
        self.assertIn("The rule:", section)
        self.assertIn("The reason:", section)
        self.assertIn("`plan` tool", section)

    def test_the_environment_prompt_tells_the_model_whether_a_plan_is_required(self):
        self.assertIn("{{plan_required}}", (ROOT / "environment.md").read_text())


if __name__ == "__main__":
    unittest.main()
