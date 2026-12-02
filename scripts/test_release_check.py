"""Regression: the version shown by the Bootstrap (manifests/distribution.manifest) once said 0.12.0 while VERSION said
0.13.0, and nothing noticed. The release check now compares every place that states the version."""
import os
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import release_check as r  # noqa: E402

ROOT = r.root


class VersionConsistency(unittest.TestCase):
    def test_the_tree_is_consistent(self):
        self.assertEqual(r.version_mismatches(open(os.path.join(ROOT, "VERSION")).read().strip()), [])

    def test_a_stale_distribution_manifest_is_reported(self):
        want = open(os.path.join(ROOT, "VERSION")).read().strip()
        bad = r.version_mismatches("9.9.9")
        self.assertTrue(any("distribution.manifest" in m for m in bad), bad)
        self.assertTrue(any("http.py" in m for m in bad), bad)
        self.assertNotEqual(want, "9.9.9")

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
