"""Installs Nexdra into a temporary prefix with scripts/install.sh and runs the INSTALLED copy against the local mock
model (not a real provider). Skips the build step when a release binary already exists (it would otherwise rebuild)."""
import json
import os
import subprocess
import sys
import tempfile
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


class InstallTest(unittest.TestCase):
    def test_install_run_and_uninstall(self):
        prefix = tempfile.mkdtemp(prefix="nexdra-prefix-")
        host = os.path.join(ROOT, "target", "release", "nexdra-host")
        self.assertTrue(os.path.exists(host), "build the release host first: cargo build --release -p nexdra-host")
        r = subprocess.run([os.path.join(ROOT, "scripts", "install.sh"), "--prefix", prefix, "--no-build"], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        share = os.path.join(prefix, "share", "nexdra")
        self.assertFalse(os.path.exists(os.path.join(share, "intelligence", "tests")), "tests are not installed")
        for must in ("intelligence/main.py", "prompts/system/main.md", "interfaces/cli_typescript/nexdra.ts", "VERSION", "target/release/nexdra-host", "protocols/sdk/typescript/nexdra_hostd.ts", "protocols/sdk/typescript/nexdra_bridge.ts", "protocols/sdk/web/app.js"):
            self.assertTrue(os.path.exists(os.path.join(share, must)), must)
        version = open(os.path.join(ROOT, "VERSION")).read().strip()
        # run it from somewhere unrelated to the checkout
        work = tempfile.mkdtemp(prefix="nexdra-work-")
        log = os.path.join(work, "mock.log")
        mock = subprocess.Popen([sys.executable, os.path.join(ROOT, "host", "tests", "mock_llm.py"), log], stdout=subprocess.PIPE, text=True)
        try:
            port = int(mock.stdout.readline())
            env = {k: v for k, v in os.environ.items() if k != "NEXDRA_HOME"}
            env.update(NEXDRA_MEMORY_CURATOR="off", NEXDRA_CONFIG_DIR=os.path.join(work, "cfg"), NEXDRA_PROVIDER="gemini", NEXDRA_API_KEY="test-key-123", NEXDRA_MODEL="talk", NEXDRA_BASE_URL=f"http://127.0.0.1:{port}")
            ver = subprocess.run([os.path.join(prefix, "bin", "nexdra-host"), "version"], capture_output=True, text=True, env=env, cwd=work)
            self.assertEqual(ver.returncode, 0, ver.stderr)
            self.assertIn(version, ver.stdout, "the installed host reports the VERSION file's version")
            # the shared-host command is imported from the installed SDK files: it must run from an installed copy (covers: a file left out of install.sh)
            hs = subprocess.run([os.path.join(prefix, "bin", "nexdra"), "hostd", "status", "--state", os.path.join(work, "hostd-state")], capture_output=True, text=True, env=env, cwd=work, timeout=60)
            self.assertEqual(hs.returncode, 0, hs.stdout + hs.stderr)
            self.assertIn("No shared host is running", hs.stdout)
            out = subprocess.run([os.path.join(prefix, "bin", "nexdra"), "run", "hello"], capture_output=True, text=True, env=env, cwd=work, timeout=90)
            self.assertEqual(out.returncode, 0, out.stdout + out.stderr)
            self.assertIn("completed", out.stdout + out.stderr)
            self.assertNotIn("test-key-123", out.stdout + out.stderr)
            posts = [json.loads(l) for l in open(log) if '"POST"' in l]
            self.assertEqual(len(posts), 1)
        finally:
            mock.kill()
        u = subprocess.run([os.path.join(ROOT, "scripts", "install.sh"), "--prefix", prefix, "--uninstall"], capture_output=True, text=True)
        self.assertEqual(u.returncode, 0)
        self.assertFalse(os.path.exists(share))
        self.assertFalse(os.path.exists(os.path.join(prefix, "bin", "nexdra")))


if __name__ == "__main__":
    unittest.main()
