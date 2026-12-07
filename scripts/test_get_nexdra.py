"""Tests scripts/get-nexdra.sh against a local, fake release (file:// URLs; no network): a good archive is verified and
unpacked without running anything from it; a tampered archive or one missing from SHA256SUMS is refused and nothing is unpacked."""
import hashlib
import io
import os
import shutil
import subprocess
import tarfile
import tempfile
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SCRIPT = os.path.join(ROOT, "scripts", "get-nexdra.sh")
V = "9.9.9"


class GetNexdra(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="nx-get-")
        self.rel = os.path.join(self.tmp, "release")
        os.makedirs(self.rel)
        self.marker = os.path.join(self.tmp, "ran")
        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode="w:gz") as t:
            for name, data in (("VERSION", V + "\n"), ("START-NEXDRA-UNIX.sh", "touch '%s'\n" % self.marker)):
                b = data.encode()
                info = tarfile.TarInfo("nexdra-%s/%s" % (V, name))
                info.size = len(b)
                info.mode = 0o755
                t.addfile(info, io.BytesIO(b))
        self.archive = os.path.join(self.rel, "nexdra-%s.tar.gz" % V)
        with open(self.archive, "wb") as f:
            f.write(buf.getvalue())
        self.write_sums(hashlib.sha256(buf.getvalue()).hexdigest())

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def write_sums(self, digest, name=None):
        with open(os.path.join(self.rel, "SHA256SUMS"), "w") as f:
            f.write("%s  %s\n" % (digest, name or "nexdra-%s.tar.gz" % V))

    def run_it(self):
        dest = os.path.join(self.tmp, "out")
        env = dict(os.environ, NEXDRA_RELEASE_BASE="file://" + self.rel)
        r = subprocess.run(["sh", SCRIPT, "--version", V, "--dir", dest], capture_output=True, text=True, env=env, timeout=60)
        return r, dest

    def test_verified_archive_is_unpacked_and_nothing_is_run(self):
        r, dest = self.run_it()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("checksum verified", r.stdout)
        with open(os.path.join(dest, "VERSION")) as f:
            self.assertEqual(f.read().strip(), V)
        self.assertFalse(os.path.exists(self.marker), "the installer must not run anything it downloaded")

    def test_tampered_archive_is_refused_and_nothing_is_unpacked(self):
        with open(self.archive, "ab") as f:
            f.write(b"x")
        r, dest = self.run_it()
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("CHECKSUM MISMATCH", r.stderr)
        self.assertFalse(os.path.exists(dest))

    def test_archive_missing_from_the_checksums_is_refused(self):
        self.write_sums("0" * 64, name="something-else.tar.gz")
        r, dest = self.run_it()
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("no entry", r.stderr)
        self.assertFalse(os.path.exists(dest))

    def test_existing_directory_is_never_overwritten(self):
        dest = os.path.join(self.tmp, "out")
        os.makedirs(dest)
        r, _ = self.run_it()
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("already exists", r.stderr)


if __name__ == "__main__":
    unittest.main()
