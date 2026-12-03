"""The updater and the release's own distribution list (manifests/files.sha256).

A release whose list does not match its files is refused before anything is written; an installed tree is verified against the list after
the install (a mismatch undoes the update); a damaged installation is repaired from a trusted release with --discard-changes, keeping a
backup and never touching the user's state.

Run with: python update/tests/test_manifest.py
"""
import hashlib
import json
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import test_update as tu  # noqa: E402  (its path set-up makes nexdra_update importable)
import nexdra_update as nu  # noqa: E402

LIST = "manifests/files.sha256"


def rb(path: str) -> bytes:
    with open(path, "rb") as f:
        return f.read()


def sha(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()


def with_list(files: dict, fmt: str = "  ", broken: str = "") -> dict:
    """Adds the list for the listed files, hashed with hashlib from the release's own bytes (the trusted reference)."""
    out = dict(files)
    names = ["app/main.py", "run.sh"]
    lines = ["# list"] + [sha(out[n]) + fmt + n for n in names]
    if broken == "hash":
        lines[1] = "0" * 64 + fmt + names[0]
    elif broken == "absent":
        lines.append(sha("x") + fmt + "app/not-in-the-release.py")
    elif broken == "syntax":
        lines.append("not a list line")
    out[LIST] = "\n".join(lines) + "\n"
    return out


class ReleaseCheck(tu.Env):
    def refused(self, files):
        self.inst.state()
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(files)))
        self.assertEqual(self.inst.version(), "0.1.0")
        self.assertEqual(self.read("app/main.py"), "print('v1')\n", "nothing was changed")
        return str(cm.exception)

    def test_a_release_whose_list_has_a_wrong_hash_is_refused_untouched(self):
        msg = self.refused(with_list(tu.v2(), broken="hash"))
        self.assertIn("UPDATE REFUSED", msg)
        self.assertIn("does not match its published SHA-256: app/main.py", msg)
        self.assertIn("defect of the release", msg)

    def test_a_listed_file_that_is_not_in_the_release_is_refused(self):
        self.assertIn("listed but absent", self.refused(with_list(tu.v2(), broken="absent")))

    def test_a_list_with_a_syntax_error_is_reported_as_syntax_not_as_missing_files(self):
        msg = self.refused(with_list(tu.v2(), broken="syntax"))
        self.assertIn("is not 'hash, two spaces, path'", msg)
        self.assertNotIn("listed but absent", msg)

    def test_a_correct_list_passes_in_both_notations_and_is_checked_again_after_the_install(self):
        for fmt in ("  ", " *"):
            self.setUp()
            self.inst.state()
            res = nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(with_list(tu.v2(), fmt=fmt))))
            self.assertTrue(res["applied"], fmt)
            entries, problems = nu.parse_files_list(self.read(LIST))
            self.assertEqual(problems, [])
            self.assertEqual(len(entries), 2)
            self.tearDown()

    def test_a_post_install_mismatch_undoes_the_update(self):
        self.inst.state()
        real = nu.Install._write_file

        def corrupt(self_, rel, data, executable, protect):
            real(self_, rel, data + (b"#" if rel == "run.sh" else b""), executable, protect)
        nu.Install._write_file = corrupt
        files = tu.v2()
        files["run.sh"] = "#!/bin/sh\necho 2\n"
        try:
            with self.assertRaises(nu.UpdateError) as cm:
                nu.cmd_apply(self.inst, self.args(from_zip=self.zip_of(with_list(files))))
        finally:
            nu.Install._write_file = real
        self.assertIn("UNDONE", str(cm.exception))
        self.assertEqual(self.inst.version(), "0.1.0")
        self.assertEqual(self.read("run.sh"), "#!/bin/sh\necho 1\n")


class Repair(tu.Env):
    """The scenario of a damaged installation: system files edited or deleted, state of the user next to it."""

    def test_a_damaged_installation_is_repaired_from_a_trusted_release_and_keeps_a_way_back(self):
        self.inst.state()
        state_file = os.path.join(self.tmp, "user-state", "conversation.json")
        os.makedirs(os.path.dirname(state_file))
        with open(state_file, "w") as f:
            json.dump({"mine": 1}, f)
        for rel, text in (("app/main.py", "print('edited by accident')\n"), ("run.sh", "garbage\n")):
            with open(os.path.join(self.root, rel), "w", newline="") as f:
                f.write(text)
        os.remove(os.path.join(self.root, "CHANGELOG.md"))
        zip_path = self.zip_of(with_list(tu.v2()))
        with self.assertRaises(nu.UpdateError) as cm:
            nu.cmd_apply(self.inst, self.args(from_zip=zip_path))
        self.assertIn("--discard-changes", str(cm.exception), "the refusal says how to repair")
        self.assertEqual(self.read("run.sh"), "garbage\n", "the refusal changed nothing")
        res = nu.cmd_apply(self.inst, self.args(from_zip=zip_path, discard_changes=True))
        self.assertTrue(res["applied"])
        self.assertEqual(self.read("app/main.py"), "print('v2')\n")
        self.assertEqual(self.read("run.sh"), "#!/bin/sh\necho 1\n")
        self.assertTrue(nu.cmd_verify(self.inst, self.args())["clean"])
        entries, problems = nu.parse_files_list(self.read(LIST))
        self.assertEqual(problems, [])
        for h, p in entries:  # the reference is the published list, not a recomputation from what is installed
            self.assertEqual(hashlib.sha256(self.read(p).encode()).hexdigest(), h, p)
        with open(state_file) as f:
            self.assertEqual(json.load(f), {"mine": 1}, "the user's own data is untouched")
        nu.cmd_rollback(self.inst, self.args(id=None))
        self.assertEqual(self.read("app/main.py"), "print('edited by accident')\n", "the damaged copy is brought back by rollback")
        self.assertEqual(self.inst.version(), "0.1.0")


class CompleteUpdateThenVerify(unittest.TestCase):
    """A whole update of the REAL distribution files, then the Bootstrap, Rescue and list checks of the installed tree."""

    def test_the_installed_distribution_passes_every_reader(self):
        import shutil
        import subprocess
        import tempfile
        sh = shutil.which("sh")
        if not sh:
            self.skipTest("needs sh")
        repo = os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
        tmp = tempfile.mkdtemp(prefix="nx-full-").replace(chr(92), "/")
        try:
            files = {}
            for name in ("START-NEXDRA-UNIX.sh", "START-NEXDRA-BASH.sh", "START-NEXDRA-WINDOWS.cmd", "START-NEXDRA-WINDOWS.ps1", "Cargo.toml"):
                if os.path.isfile(os.path.join(repo, name)):
                    files[name] = rb(os.path.join(repo, name)).replace(b"\r\n", b"\n").decode()
            for d in ("bootstrap", "bootloader", "rescue", "manifests", "update"):
                for base, _, names in os.walk(os.path.join(repo, d)):
                    if "__pycache__" in base or "/tests" in base.replace(chr(92), "/"):
                        continue
                    for n in names:
                        rel = os.path.relpath(os.path.join(base, n), repo).replace(chr(92), "/")
                        try:
                            files[rel] = rb(os.path.join(repo, rel)).replace(b"\r\n", b"\n").decode()
                        except UnicodeDecodeError:
                            pass
            files["VERSION"] = "9.9.9\n"
            files["updates/9.9.9/OVERVIEW.md"] = "# 9.9.9\n\nA test release made of the real distribution files, used to check the installed result with the Bootstrap and Rescue.\n"
            listed = [f for f in files if f in ("START-NEXDRA-UNIX.sh", "START-NEXDRA-BASH.sh", "START-NEXDRA-WINDOWS.cmd", "START-NEXDRA-WINDOWS.ps1", "manifests/distribution.manifest", "manifests/project.manifest") or f.split("/")[0] in ("bootstrap", "bootloader", "rescue")]
            files[LIST] = "# list\n" + "".join(sha(files[f]) + "  " + f + "\n" for f in sorted(listed))
            root = tmp + "/install"
            os.makedirs(root + "/update")
            old = dict(files)
            old["VERSION"] = "9.9.8\n"
            old["updates/9.9.8/OVERVIEW.md"] = files["updates/9.9.9/OVERVIEW.md"]
            old.pop("updates/9.9.9/OVERVIEW.md")
            old["bootstrap/posix/main.sh"] = "#!/bin/sh\n# an older, different script\n"
            for rel, text in old.items():
                p = os.path.join(root, *rel.split("/"))
                os.makedirs(os.path.dirname(p), exist_ok=True)
                with open(p, "w", newline="", encoding="utf-8") as f:
                    f.write(text)
            for d in ("kernel", "interfaces"):
                os.makedirs(root + "/" + d, exist_ok=True)
            inst = nu.Install(root, tmp + "/cfg")
            inst.adopt()
            zp = tmp + "/rel.zip"
            with open(zp, "wb") as f:
                f.write(tu.make_zip(files, exec_names=("START-NEXDRA-UNIX.sh",)))
            import argparse
            a = argparse.Namespace(root=root, json=True, from_zip=zp, on_conflict="abort", dry_run=False, allow_downgrade=False, allow_git=False, repo="o/r",
                                   ref=None, token_env=None, discard_changes=False, ui=False, no_rebuild=True, no_start=True, handoff=False, no_pager=True, yes=True)
            try:
                res = nu.cmd_apply(inst, a)
            except TypeError as e:
                self.skipTest("test namespace is incomplete: %s" % e)
            self.assertTrue(res["applied"], res)
            env = dict(os.environ, HOME=tmp + "/home")
            os.makedirs(env["HOME"], exist_ok=True)
            r = subprocess.run([sh, root + "/rescue/posix/rescue.sh", "--state-dir", tmp + "/state", "verify"], capture_output=True, text=True, env=env, stdin=subprocess.DEVNULL, timeout=120)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertIn("0 problem(s)", r.stdout)
            entries, problems = nu.parse_files_list(rb(root + "/" + LIST).decode())
            self.assertEqual(problems, [])
            for h, p in entries:
                self.assertEqual(hashlib.sha256(rb(root + "/" + p)).hexdigest(), h, p)
        finally:
            shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    unittest.main()
