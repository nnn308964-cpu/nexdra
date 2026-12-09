"""Regression: the version shown by the Bootstrap (manifests/distribution.manifest) once said 0.12.0 while VERSION said
0.13.0, and nothing noticed. The release check now compares every place that states the version or the product name with
release.conf, the single source."""
import os
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import release_check as r  # noqa: E402

ROOT = r.root


class StaleVersionClaims(unittest.TestCase):
    """Documents must not claim a version as current or carry one in a title: both are wrong at the next release (a test report titled with an old
    version, an architecture note saying 'this repository is X')."""

    def test_the_documents_of_the_tree_are_clean(self):
        self.assertEqual(r.stale_version_claims(), [])

    def test_the_patterns_catch_what_went_stale_before(self):
        for bad in ("# Request runtime: repository integration map (v0.13.0)", "This repository is 0.13.0; the baseline", "The current release is 1.2.3.", "## Part (0.9.1)"):
            self.assertTrue(r.CURRENT_CLAIM_RE.search(bad) or r.TITLE_VERSION_RE.match(bad), bad)

    def test_history_wording_is_allowed(self):
        for ok in ("# ACS: the Autonomous Capability System (introduced in 0.11.0)", "The update system is new in 0.14.0.", "Written against 0.9.0; checked at 0.13.0.", "since 0.15.5"):
            self.assertFalse(r.CURRENT_CLAIM_RE.search(ok) or r.TITLE_VERSION_RE.match(ok), ok)

    def test_the_audit_runs_without_changing_anything(self):
        out = subprocess.run([sys.executable, os.path.join(ROOT, "scripts", "release_check.py"), "--audit"], capture_output=True, text=True, cwd=ROOT)
        self.assertEqual(out.returncode, 0, out.stdout[-1500:])
        self.assertIn("version audit: clean", out.stdout)

    def test_the_instructions_for_assistants_state_the_version_rules(self):
        text = open(os.path.join(ROOT, "AGENTS.md"), encoding="utf-8").read()
        for needle in ("release.conf", "set_version.sh", "release_check.py --audit", "OVERVIEW.md", "Documents never state the current version"):
            self.assertIn(needle, text)
        for pointer in ("CONTRIBUTING.md", "PROJECT_RULES.md"):
            self.assertIn("AGENTS.md", open(os.path.join(ROOT, pointer), encoding="utf-8").read(), pointer)


class VersionConsistency(unittest.TestCase):
    def test_the_tree_is_consistent(self):
        self.assertEqual(r.version_mismatches(r.conf()["version"]), [])

    def test_a_stale_distribution_manifest_is_reported(self):
        want = r.conf()["version"]
        bad = r.version_mismatches("9.9.9")
        self.assertTrue(any("distribution.manifest" in m for m in bad), bad)
        self.assertTrue(any("VERSION is not what release.conf says" in m for m in bad), bad)
        self.assertNotEqual(want, "9.9.9")

    def test_the_user_agent_and_the_archive_names_come_from_release_conf(self):
        sys.path.insert(0, os.path.join(ROOT, "intelligence"))
        from nexdra_intel import http
        self.assertEqual((http.USER_AGENT_PRODUCT, http.USER_AGENT_VERSION), (r.conf()["product"], r.conf()["version"]))
        text = open(os.path.join(ROOT, "scripts", "release_build.sh"), encoding="utf-8").read()
        self.assertIn("release.conf", text)

    def test_set_version_derives_every_copy_from_release_conf(self):
        with tempfile.TemporaryDirectory() as d:
            for rel in ("release.conf", "VERSION", "Cargo.toml", "Cargo.lock"):
                shutil.copy(os.path.join(ROOT, rel), os.path.join(d, rel))
            for sub in ("scripts", "manifests", "docs", "updates"):
                os.makedirs(os.path.join(d, sub), exist_ok=True)
            for rel in ("scripts/set_version.sh", "scripts/gen_manifests.sh", "manifests/distribution.manifest"):
                shutil.copy(os.path.join(ROOT, rel), os.path.join(d, rel))
            with open(os.path.join(d, "scripts", "sbom.py"), "w") as f:
                f.write("")
            p = subprocess.run(["sh", "scripts/set_version.sh", "8.8.8"], cwd=d, capture_output=True, text=True)
            self.assertEqual(p.returncode, 0, p.stdout + p.stderr)
            self.assertIn("version=8.8.8", open(os.path.join(d, "release.conf")).read())
            self.assertEqual(open(os.path.join(d, "VERSION")).read().strip(), "8.8.8")
            self.assertIn('version = "8.8.8"', open(os.path.join(d, "Cargo.toml")).read())
            self.assertIn("version=8.8.8", open(os.path.join(d, "manifests", "distribution.manifest")).read())
            self.assertIn("8.8.8", open(os.path.join(d, "Cargo.lock")).read())
            self.assertTrue(os.path.isfile(os.path.join(d, "updates", "8.8.8", "OVERVIEW.md")))

    def test_gen_manifests_writes_the_version_from_the_version_file(self):
        with tempfile.TemporaryDirectory() as d:
            os.makedirs(os.path.join(d, "manifests"))
            shutil.copy(os.path.join(ROOT, "scripts", "gen_manifests.sh"), os.path.join(d, "gen.sh"))
            open(os.path.join(d, "VERSION"), "w").write("7.7.7\n")
            open(os.path.join(d, "manifests", "distribution.manifest"), "w").write("format_version=1\nversion=0.0.1\nproduct=Nexdra\n")
            subprocess.run(["sh", os.path.join(d, "gen.sh"), d], check=True, capture_output=True)
            text = open(os.path.join(d, "manifests", "distribution.manifest")).read()
            self.assertIn("version=7.7.7", text)
            self.assertNotIn("0.0.1", text)
            self.assertIn("product=Nexdra", text)


if __name__ == "__main__":
    unittest.main()
