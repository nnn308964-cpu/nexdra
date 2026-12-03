"""The contract of manifests/files.sha256, tested WITHOUT trusting the generator it describes.

Every manifest used to judge a reader is written here with hashlib (or hand-made to be wrong); the generator is only tested against
hashlib, never used as the reference. Readers under test: the POSIX Bootstrap entry, the Rescue utility, the PowerShell entry/Bootstrap
(when PowerShell exists) and the updater's release check.

Run with: python tests/distribution/test_manifest_contract.py
"""
import hashlib
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

REPO = os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))


def px(path: str) -> str:
    """A path a POSIX sh accepts on every platform (Git Bash takes C:/...)."""
    return path.replace(chr(92), "/")

sys.path.insert(0, os.path.join(REPO, "update"))
import nexdra_update as nu  # noqa: E402

CANON = re.compile(r"^[0-9a-f]{64}  [^ *].*$")
COPY = ["START-NEXDRA-UNIX.sh", "START-NEXDRA-BASH.sh", "START-NEXDRA-WINDOWS.cmd", "START-NEXDRA-WINDOWS.ps1", "bootstrap", "bootloader", "rescue", "manifests", "VERSION"]
SH = shutil.which("sh")
PS = shutil.which("pwsh") or shutil.which("powershell")


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def listed_files(root):
    """The files the list must cover: the entries, the Bootstrap, Bootloader and Rescue (not their tests), the two manifests."""
    out = [f for f in COPY[:4] if os.path.isfile(os.path.join(root, f))] + ["manifests/distribution.manifest", "manifests/project.manifest"]
    for d in ("bootstrap", "bootloader", "rescue"):
        for base, _, names in os.walk(os.path.join(root, d)):
            if "/tests" in base.replace("\\", "/"):
                continue
            out += [os.path.relpath(os.path.join(base, n), root).replace("\\", "/") for n in names]
    return out


def write_list(root, files=None, fmt="  ", tamper=None):
    """Writes manifests/files.sha256 from the bytes on disk with hashlib. fmt is the separator between hash and path."""
    lines = ["# test manifest"]
    for rel in files or listed_files(root):
        with open(os.path.join(root, rel), "rb") as f:
            lines.append(sha(f.read()) + fmt + rel)
    if tamper:
        lines = tamper(lines)
    with open(os.path.join(root, "manifests", "files.sha256"), "w", newline="\n") as f:
        f.write("\n".join(lines) + "\n")


@unittest.skipUnless(SH, "needs a POSIX sh")
class Readers(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="nx-mc-")
        self.tmp = px(self.tmp)
        self.root = os.path.join(self.tmp, "pkg dir")
        os.makedirs(self.root)
        for name in COPY:
            src = os.path.join(REPO, name)
            if os.path.isdir(src):
                shutil.copytree(src, os.path.join(self.root, name), ignore=shutil.ignore_patterns("__pycache__"))
            elif os.path.isfile(src):
                shutil.copy(src, self.root)
        for d in ("kernel", "interfaces"):
            os.makedirs(os.path.join(self.root, d), exist_ok=True)
        open(os.path.join(self.root, "Cargo.toml"), "w").close()
        self.state = os.path.join(self.tmp, "state")
        self.env = dict(os.environ, HOME=os.path.join(self.tmp, "home"), NEXDRA_BIN_DIR=os.path.join(self.tmp, "home", ".local", "bin"))
        os.makedirs(self.env["HOME"], exist_ok=True)

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def sh(self, *args, env=None, cwd=None):
        p = subprocess.run([SH, *args], capture_output=True, text=True, env=env or self.env, cwd=cwd or self.tmp, stdin=subprocess.DEVNULL, timeout=120)
        return p.returncode, p.stdout + p.stderr

    def assert_boot(self, ok: bool, msg: str = ""):
        """The POSIX Bootstrap refuses a POSIX layer on Windows by design (BOOT-001), so on Git Bash only Rescue and the others are judged;
        on Linux, macOS and Termux the Bootstrap is judged too."""
        if re.search(r"MINGW|MSYS|CYGWIN", subprocess.run(["uname", "-s"], capture_output=True, text=True).stdout):
            return
        rc, out = self.sh(px(os.path.join(self.root, "START-NEXDRA-UNIX.sh")), "--state-dir", px(self.state), "--verify")
        if ok:
            self.assertEqual(rc, 0, out)
        else:
            self.assertNotEqual(rc, 0, msg or out)

    def rescue(self):
        return self.sh(px(os.path.join(self.root, "rescue", "posix", "rescue.sh")), "--state-dir", px(self.state), "verify")

    # ---- 1-2 the generator
    def test_the_generator_never_copies_the_tool_output_and_uses_exactly_two_spaces(self):
        real = shutil.which("sha256sum")
        if not real:
            self.skipTest("no sha256sum to wrap")
        bindir = os.path.join(self.tmp, "stub")
        os.makedirs(bindir)
        stub = os.path.join(bindir, "sha256sum")
        with open(stub, "w", newline="\n") as f:
            f.write('#!/bin/sh\n"%s" "$@" | sed \'s/  / */\'\n' % real.replace("\\", "/"))  # a binary-mode style " *name" for every file
        os.chmod(stub, 0o755)
        env = dict(self.env, PATH=bindir + os.pathsep + os.environ["PATH"])
        bindir = px(bindir)
        # the stub really produces the legacy form
        rc, out = self.sh(px(stub), px(os.path.join(self.root, "VERSION")), env=env)
        self.assertRegex(out, "^.?[0-9a-f]{64} [*]", out)
        rc, out = self.sh(px(os.path.join(REPO, "scripts", "gen_manifests.sh")), px(self.root), env=env, cwd=self.root)
        self.assertEqual(rc, 0, out)
        with open(os.path.join(self.root, "manifests", "files.sha256"), newline="") as f:
            lines = [l for l in f.read().split("\n") if l and not l.startswith("#")]
        self.assertGreaterEqual(len(lines), 15)
        for l in lines:
            self.assertRegex(l, CANON)
            self.assertNotIn(" *", l)
            h, p = l.split("  ", 1)
            with open(os.path.join(self.root, p), "rb") as fh:
                self.assertEqual(sha(fh.read()), h, p)  # the reference is hashlib, not the generator
        self.assertEqual(sorted(p.split("  ", 1)[1] for p in lines), sorted(set(listed_files(self.root))))

    def test_a_generated_manifest_passes_bootstrap_and_rescue(self):
        rc, out = self.sh(px(os.path.join(REPO, "scripts", "gen_manifests.sh")), px(self.root), cwd=self.root)
        self.assertEqual(rc, 0, out)
        self.assert_boot(True)
        rc, out = self.rescue()
        self.assertEqual(rc, 0, out)
        self.assertIn("0 problem(s)", out)

    # ---- 3-4 independent reference manifest
    def test_a_manifest_written_by_hashlib_passes_bootstrap_and_rescue(self):
        write_list(self.root)
        self.assert_boot(True)
        rc, out = self.rescue()
        self.assertEqual(rc, 0, out)
        self.assertIn("0 problem(s)", out)

    # ---- 6 legacy marker
    def test_the_legacy_binary_marker_is_read_the_same_way_by_every_reader(self):
        write_list(self.root, fmt=" *")
        self.assert_boot(True)
        rc, out = self.rescue()
        self.assertEqual(rc, 0, out)
        entries, problems = nu.parse_files_list(open(os.path.join(self.root, "manifests", "files.sha256")).read())
        self.assertEqual(problems, [])
        self.assertTrue(all(not p.startswith("*") for _, p in entries))

    # ---- 7-8 real damage is still found
    def test_a_missing_file_is_still_detected(self):
        write_list(self.root)
        os.remove(os.path.join(self.root, "bootstrap", "posix", "platform.sh"))
        rc, out = self.rescue()
        self.assertNotEqual(rc, 0)
        self.assertIn("MISSING   bootstrap/posix/platform.sh", out)
        self.assertIn("1 missing", out)
        self.assert_boot(False)

    def test_a_modified_file_is_detected_by_its_hash(self):
        write_list(self.root)
        with open(os.path.join(self.root, "rescue", "posix", "rescue.sh"), "ab") as f:
            f.write(b"\n# changed\n")
        rc, out = self.rescue()
        self.assertNotEqual(rc, 0)
        self.assertIn("CHANGED   rescue/posix/rescue.sh", out)
        with open(os.path.join(self.root, "bootstrap", "posix", "main.sh"), "ab") as f:
            f.write(b"\n# changed\n")
        self.assert_boot(False)

    # ---- 9 malformed
    def test_malformed_hashes_unsafe_paths_and_bad_separators_are_syntax_errors_not_missing_files(self):
        cases = {
            "short hash": lambda ls: [ls[0], "abc123  VERSION"] + ls[1:],
            "uppercase hash": lambda ls: [ls[0], ls[1].split("  ", 1)[0].upper() + "  " + ls[1].split("  ", 1)[1]] + ls[2:],
            "one space": lambda ls: [ls[0], ls[1].replace("  ", " ", 1)] + ls[2:],
            "tab": lambda ls: [ls[0], ls[1].replace("  ", "\t", 1)] + ls[2:],
            "unsafe path": lambda ls: ls + ["0" * 64 + "  ../outside.sh"],
            "absolute path": lambda ls: ls + ["0" * 64 + "  /etc/passwd"],
        }
        for name, tamper in cases.items():
            with self.subTest(name):
                write_list(self.root, tamper=tamper)
                rc, out = self.rescue()
                self.assertNotEqual(rc, 0, out)
                self.assertRegex(out, r"BAD LIST LINE|UNSAFE PATH", out)
                self.assertNotIn("MISSING", out, "a syntax problem must not be reported as a missing file")
                self.assertIn("list syntax", out)
                self.assert_boot(False, name)

    # ---- 5 PowerShell
    @unittest.skipUnless(PS, "no PowerShell on this machine")
    def test_powershell_reads_the_same_format(self):
        script = os.path.join(self.root, "bootstrap", "powershell", "nexdra-bootstrap.ps1")

        def run(root):
            cmd = ". '%s'; $r = Test-NxFiles -Root '%s'; if ($r) { Write-Output ('PROBLEM: ' + $r) } else { Write-Output 'OK' }" % (script, root)
            p = subprocess.run([PS, "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", cmd], capture_output=True, text=True, timeout=120)
            return (p.stdout + p.stderr).strip()
        write_list(self.root)
        self.assertEqual(run(self.root), "OK")
        write_list(self.root, fmt=" *")
        self.assertEqual(run(self.root), "OK")
        write_list(self.root, tamper=lambda ls: ls + ["zz  VERSION"])
        self.assertIn("malformed line", run(self.root))
        write_list(self.root)
        with open(os.path.join(self.root, "VERSION" if False else "rescue/posix/rescue.sh"), "ab") as f:
            f.write(b"x")
        self.assertIn("changed: rescue/posix/rescue.sh", run(self.root))


class Repository(unittest.TestCase):
    def test_the_committed_manifest_matches_the_committed_files(self):
        """What a clone (and the update archive) contains is what the list publishes. Compared with hashlib over git's own blobs."""
        if not shutil.which("git") or not os.path.isdir(os.path.join(REPO, ".git")):
            self.skipTest("not a git checkout")
        text = subprocess.run(["git", "show", "HEAD:manifests/files.sha256"], cwd=REPO, capture_output=True).stdout.decode()
        entries, problems = nu.parse_files_list(text)
        self.assertEqual(problems, [])
        self.assertGreaterEqual(len(entries), 15)
        for line in text.splitlines():
            if line and not line.startswith("#"):
                self.assertRegex(line, CANON)
        for h, p in entries:
            blob = subprocess.run(["git", "show", "HEAD:" + p], cwd=REPO, capture_output=True).stdout
            self.assertEqual(sha(blob), h, p)


if __name__ == "__main__":
    unittest.main()
